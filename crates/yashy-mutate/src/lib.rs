//! Mutation operators over the parser AST.
//!
//! A mutant is a small, deliberate change to a program: a test suite that
//! still passes after a mutant is applied did not prove the behaviour that
//! mutant changed. The operators here are data with stable names, so a score
//! names the operator that survived. Nothing in this crate runs a program or
//! edits a source file: it produces AST values a driver can compile.

use yashy_parser::ast::{BinOp, Expr, Literal};

/// The outcome counts of one campaign.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MutationReport {
    pub killed: usize,
    pub survived: usize,
    pub timed_out: usize,
    pub equivalent: usize,
}

impl MutationReport {
    /// Killed mutants over all non-equivalent mutants, as a percentage.
    ///
    /// Equivalent mutants are excluded from the denominator: they are the same
    /// program written differently, so counting them as survivors would punish
    /// a suite for a fact it cannot observe. A time-out counts as killed only
    /// when the target's own budget says so, so it is reported separately and
    /// excluded here as well.
    pub fn score(self) -> f64 {
        let relevant = self.killed + self.survived;
        if relevant == 0 {
            return 0.0;
        }
        self.killed as f64 * 100.0 / relevant as f64
    }

    /// The schema-v1 report a CI job can read and gate.
    pub fn to_json(self) -> yashy_common::Json {
        use yashy_common::Json;
        let mut report = Json::object();
        report.set("schema_version", Json::number(1));
        report.set("tool", Json::string("mutate"));
        report.set("killed", Json::number(self.killed as i64));
        report.set("survived", Json::number(self.survived as i64));
        report.set("timed_out", Json::number(self.timed_out as i64));
        report.set("equivalent", Json::number(self.equivalent as i64));
        report.set("score", Json::string(self.score().to_string()));
        report
    }
}

/// An operator family and what it changes. The name is stable across releases.
pub const OPERATORS: &[(&str, &str)] = &[
    (
        "AOR",
        "replace an arithmetic operator with a neighbouring one",
    ),
    ("ROR", "replace a comparison with a neighbouring one"),
    ("COR", "replace a boolean connective with the other one"),
    ("BOOL", "negate a boolean literal"),
    ("ZERO", "replace a non-zero integer literal with zero"),
    ("NEXT", "replace an integer literal with the next one"),
    ("OPT", "replace a Some(x) construction with None"),
    ("TRY", "drop the ? propagation operator"),
    ("MOV", "drop a move ownership transfer"),
    (
        "ARM",
        "swap the bodies of adjacent switch arms (the Option/Result arm mutant)",
    ),
    ("DEL", "delete a .free() release statement"),
];

/// One AST-level mutation of one expression.
#[derive(Clone, Debug)]
pub struct Mutant {
    pub operator: &'static str,
    pub expr: Expr,
}

/// The arithmetic replacement pairs. Each pair is symmetric.
fn arithmetic(op: BinOp) -> Option<BinOp> {
    match op {
        BinOp::Add => Some(BinOp::Sub),
        BinOp::Sub => Some(BinOp::Add),
        BinOp::Mul => Some(BinOp::Div),
        BinOp::Div => Some(BinOp::Mul),
        BinOp::Rem => Some(BinOp::Mul),
        BinOp::Shl => Some(BinOp::Shr),
        BinOp::Shr => Some(BinOp::Shl),
        BinOp::BitAnd => Some(BinOp::BitOr),
        BinOp::BitOr => Some(BinOp::BitAnd),
        BinOp::BitXor => Some(BinOp::BitAnd),
        _ => None,
    }
}

/// The relational replacement pairs.
fn relational(op: BinOp) -> Option<BinOp> {
    match op {
        BinOp::Eq => Some(BinOp::Ne),
        BinOp::Ne => Some(BinOp::Eq),
        BinOp::Lt => Some(BinOp::Le),
        BinOp::Le => Some(BinOp::Lt),
        BinOp::Gt => Some(BinOp::Ge),
        BinOp::Ge => Some(BinOp::Gt),
        _ => None,
    }
}

/// Produce the mutants of one expression.
///
/// A mutant keeps every span: it is the same source location with a different
/// operator or literal, so a driver can attribute a survival to the line the
/// reader wrote. Expressions with no applicable operator have no mutants.
pub fn mutants(expr: &Expr) -> Vec<Mutant> {
    match expr {
        Expr::Binary { op, lhs, rhs, span } => {
            let mut out = Vec::new();
            if let Some(replacement) = arithmetic(*op) {
                out.push(Mutant {
                    operator: "AOR",
                    expr: Expr::Binary {
                        op: replacement,
                        lhs: lhs.clone(),
                        rhs: rhs.clone(),
                        span: *span,
                    },
                });
            }
            if let Some(replacement) = relational(*op) {
                out.push(Mutant {
                    operator: "ROR",
                    expr: Expr::Binary {
                        op: replacement,
                        lhs: lhs.clone(),
                        rhs: rhs.clone(),
                        span: *span,
                    },
                });
            }
            if *op == BinOp::And || *op == BinOp::Or {
                let replacement = if *op == BinOp::And {
                    BinOp::Or
                } else {
                    BinOp::And
                };
                out.push(Mutant {
                    operator: "COR",
                    expr: Expr::Binary {
                        op: replacement,
                        lhs: lhs.clone(),
                        rhs: rhs.clone(),
                        span: *span,
                    },
                });
            }
            out
        }
        Expr::Literal(Literal::Bool(value), span) => vec![Mutant {
            operator: "BOOL",
            expr: Expr::Literal(Literal::Bool(!value), *span),
        }],
        Expr::Literal(Literal::I64(value), span) => {
            let mut out = Vec::new();
            if *value != 0 {
                out.push(Mutant {
                    operator: "ZERO",
                    expr: Expr::Literal(Literal::I64(0), *span),
                });
            }
            if *value < i64::MAX {
                out.push(Mutant {
                    operator: "NEXT",
                    expr: Expr::Literal(Literal::I64(value + 1), *span),
                });
            }
            out
        }
        Expr::CompareChain {
            operands,
            ops,
            span,
        } => {
            let mut out = Vec::new();
            for (index, op) in ops.iter().enumerate() {
                if let Some(replacement) = relational(*op) {
                    let mut replaced = ops.clone();
                    replaced[index] = replacement;
                    out.push(Mutant {
                        operator: "ROR",
                        expr: Expr::CompareChain {
                            operands: operands.clone(),
                            ops: replaced,
                            span: *span,
                        },
                    });
                }
            }
            out
        }
        Expr::Call {
            callee, args, span, ..
        } if callee.len() == 1 && callee[0] == "Some" && args.len() == 1 => {
            vec![Mutant {
                operator: "OPT",
                expr: Expr::Ident(vec!["None".to_string()], *span),
            }]
        }
        Expr::Try { expr, .. } => vec![Mutant {
            operator: "TRY",
            expr: (**expr).clone(),
        }],
        Expr::Move(inner, _) => vec![Mutant {
            operator: "MOV",
            expr: (**inner).clone(),
        }],
        _ => Vec::new(),
    }
}

/// The arm-swap mutants of a switch expression: each adjacent pair of arms
/// with its bodies exchanged.
///
/// Swapping bodies is the Option/Result arm mutant. The patterns stay put,
/// so `Some` still reaches the first arm and `None` the second — only what
/// each arm *does* changes, which is exactly the behaviour a test that
/// exercises one arm but asserts the other's answer cannot tell apart
/// unless it checks both. Arms keep their patterns, guards and spans.
pub fn switch_mutants(expr: &Expr) -> Vec<Mutant> {
    let Expr::SwitchExpr {
        subject,
        arms,
        span,
    } = expr
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for index in 0..arms.len().saturating_sub(1) {
        let mut swapped = arms.clone();
        let first_body = swapped[index].body.clone();
        swapped[index].body = swapped[index + 1].body.clone();
        swapped[index + 1].body = first_body;
        out.push(Mutant {
            operator: "ARM",
            expr: Expr::SwitchExpr {
                subject: subject.clone(),
                arms: swapped,
                span: *span,
            },
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use yashy_common::Span;

    fn binary(op: BinOp) -> Expr {
        Expr::Binary {
            op,
            lhs: Box::new(Expr::Literal(Literal::I64(1), Span::new(0, 1))),
            rhs: Box::new(Expr::Literal(Literal::I64(2), Span::new(2, 3))),
            span: Span::new(0, 3),
        }
    }

    #[test]
    fn addition_and_less_than_each_have_one_mutant() {
        let sum = mutants(&binary(BinOp::Add));
        assert_eq!(sum.len(), 1);
        assert_eq!(sum[0].operator, "AOR");
        let less = mutants(&binary(BinOp::Lt));
        assert_eq!(less.len(), 1);
        assert_eq!(less[0].operator, "ROR");
    }

    #[test]
    fn a_boolean_literal_is_negated_and_keeps_its_span() {
        let original = Expr::Literal(Literal::Bool(true), Span::new(4, 8));
        let found = mutants(&original);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].operator, "BOOL");
        match &found[0].expr {
            Expr::Literal(Literal::Bool(false), span) => assert_eq!(*span, Span::new(4, 8)),
            other => panic!("expected a false literal, got {other:?}"),
        }
    }

    #[test]
    fn an_integer_literal_gets_zero_and_next_without_losing_its_span() {
        let original = Expr::Literal(Literal::I64(7), Span::new(2, 4));
        let found = mutants(&original);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].operator, "ZERO");
        assert_eq!(found[1].operator, "NEXT");
        match (&found[0].expr, &found[1].expr) {
            (Expr::Literal(Literal::I64(0), first), Expr::Literal(Literal::I64(8), second)) => {
                assert_eq!(*first, Span::new(2, 4));
                assert_eq!(*second, Span::new(2, 4));
            }
            other => panic!("expected two integer mutants, got {other:?}"),
        }
        let zero = Expr::Literal(Literal::I64(0), Span::new(0, 1));
        assert_eq!(mutants(&zero).len(), 1);
    }

    #[test]
    fn a_score_excludes_equivalent_and_timed_out_mutants() {
        let report = MutationReport {
            killed: 8,
            survived: 2,
            timed_out: 3,
            equivalent: 5,
        };
        assert_eq!(report.score(), 80.0);
        assert!(report.to_json().render().contains("\"score\": \"80\""));
    }

    #[test]
    fn an_empty_campaign_scores_zero() {
        let report = MutationReport {
            killed: 0,
            survived: 0,
            timed_out: 0,
            equivalent: 0,
        };
        assert_eq!(report.score(), 0.0);
    }

    #[test]
    fn every_operator_name_is_documented() {
        for (name, description) in OPERATORS {
            assert!(!name.is_empty() && !description.is_empty());
        }
    }

    fn call1(name: &str, arg: Expr) -> Expr {
        Expr::Call {
            callee: vec![name.to_string()],
            type_args: Vec::new(),
            args: vec![yashy_parser::ast::CallArg {
                name: None,
                value: arg,
                span: Span::new(0, 1),
            }],
            unsafe_call: false,
            span: Span::new(0, 4),
        }
    }

    #[test]
    fn some_becomes_none() {
        let original = call1("Some", Expr::Literal(Literal::I64(3), Span::new(5, 6)));
        let found = mutants(&original);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].operator, "OPT");
        match &found[0].expr {
            Expr::Ident(path, span) => {
                assert_eq!(path, &vec!["None".to_string()]);
                assert_eq!(*span, Span::new(0, 4));
            }
            other => panic!("expected a None ident, got {other:?}"),
        }
        // Ok is not an Option constructor: no OPT mutant is invented for it.
        let ok = call1("Ok", Expr::Literal(Literal::I64(3), Span::new(3, 4)));
        assert!(mutants(&ok).is_empty());
    }

    #[test]
    fn try_and_move_drop_their_keyword() {
        let inner = Expr::Literal(Literal::I64(1), Span::new(4, 5));
        let propagated = Expr::Try {
            expr: Box::new(inner.clone()),
            span: Span::new(4, 6),
        };
        let found = mutants(&propagated);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].operator, "TRY");
        assert_eq!(found[0].expr, inner);

        let moved = Expr::Move(Box::new(inner.clone()), Span::new(0, 6));
        let found = mutants(&moved);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].operator, "MOV");
        assert_eq!(found[0].expr, inner);
    }

    #[test]
    fn each_compare_chain_operator_mutates() {
        let chain = Expr::CompareChain {
            operands: vec![
                Expr::Literal(Literal::I64(1), Span::new(0, 1)),
                Expr::Literal(Literal::I64(2), Span::new(3, 4)),
                Expr::Literal(Literal::I64(3), Span::new(8, 9)),
            ],
            ops: vec![BinOp::Lt, BinOp::Eq],
            span: Span::new(0, 9),
        };
        let found = mutants(&chain);
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|m| m.operator == "ROR"));
        match &found[0].expr {
            Expr::CompareChain { ops, .. } => assert_eq!(ops, &vec![BinOp::Le, BinOp::Eq]),
            other => panic!("expected a compare chain, got {other:?}"),
        }
        match &found[1].expr {
            Expr::CompareChain { ops, .. } => assert_eq!(ops, &vec![BinOp::Lt, BinOp::Ne]),
            other => panic!("expected a compare chain, got {other:?}"),
        }
    }

    #[test]
    fn adjacent_switch_arm_bodies_swap() {
        use yashy_parser::ast::{Pattern, SwitchArm};
        let arm = |body: i64, start: u32| SwitchArm {
            pattern: Pattern::Wildcard(Span::new(start, start + 1)),
            guard: None,
            body: Expr::Literal(Literal::I64(body), Span::new(start, start + 1)),
            is_default: false,
            span: Span::new(start, start + 1),
        };
        let switch = Expr::SwitchExpr {
            subject: Box::new(Expr::Literal(Literal::I64(1), Span::new(7, 8))),
            arms: vec![arm(10, 20), arm(20, 30), arm(30, 40)],
            span: Span::new(0, 50),
        };
        let found = switch_mutants(&switch);
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|m| m.operator == "ARM"));
        match &found[0].expr {
            Expr::SwitchExpr { arms, .. } => {
                let bodies: Vec<i64> = arms
                    .iter()
                    .map(|a| match &a.body {
                        Expr::Literal(Literal::I64(v), _) => *v,
                        other => panic!("expected a literal body, got {other:?}"),
                    })
                    .collect();
                assert_eq!(bodies, vec![20, 10, 30]);
            }
            other => panic!("expected a switch, got {other:?}"),
        }
        // A non-switch expression has no arm mutants.
        assert!(switch_mutants(&binary(BinOp::Add)).is_empty());
    }

    #[test]
    fn every_arithmetic_pair_mutates_to_its_neighbour() {
        // The whole table, not two representatives: a deleted match arm is
        // a survivor the nightly cargo-mutants run named (2026-12-06).
        let pairs = [
            (BinOp::Add, BinOp::Sub),
            (BinOp::Sub, BinOp::Add),
            (BinOp::Mul, BinOp::Div),
            (BinOp::Div, BinOp::Mul),
            (BinOp::Rem, BinOp::Mul),
            (BinOp::Shl, BinOp::Shr),
            (BinOp::Shr, BinOp::Shl),
            (BinOp::BitAnd, BinOp::BitOr),
            (BinOp::BitOr, BinOp::BitAnd),
            (BinOp::BitXor, BinOp::BitAnd),
        ];
        for (op, replacement) in pairs {
            let found = mutants(&binary(op));
            assert_eq!(found.len(), 1, "{op:?} must have exactly one mutant");
            assert_eq!(found[0].operator, "AOR");
            match &found[0].expr {
                Expr::Binary { op: got, .. } => assert_eq!(*got, replacement, "{op:?}"),
                other => panic!("expected a binary mutant, got {other:?}"),
            }
        }
    }

    #[test]
    fn every_relational_pair_mutates_to_its_neighbour() {
        let pairs = [
            (BinOp::Eq, BinOp::Ne),
            (BinOp::Ne, BinOp::Eq),
            (BinOp::Lt, BinOp::Le),
            (BinOp::Le, BinOp::Lt),
            (BinOp::Gt, BinOp::Ge),
            (BinOp::Ge, BinOp::Gt),
        ];
        for (op, replacement) in pairs {
            let found = mutants(&binary(op));
            assert_eq!(found.len(), 1, "{op:?} must have exactly one mutant");
            assert_eq!(found[0].operator, "ROR");
            match &found[0].expr {
                Expr::Binary { op: got, .. } => assert_eq!(*got, replacement, "{op:?}"),
                other => panic!("expected a binary mutant, got {other:?}"),
            }
        }
    }

    #[test]
    fn boolean_connectives_swap() {
        for (op, replacement) in [(BinOp::And, BinOp::Or), (BinOp::Or, BinOp::And)] {
            let found = mutants(&binary(op));
            assert_eq!(found.len(), 1, "{op:?} must have exactly one mutant");
            assert_eq!(found[0].operator, "COR");
            match &found[0].expr {
                Expr::Binary { op: got, .. } => assert_eq!(*got, replacement, "{op:?}"),
                other => panic!("expected a binary mutant, got {other:?}"),
            }
        }
    }

    #[test]
    fn the_largest_literal_has_no_next_mutant() {
        // `value < i64::MAX` is the boundary: at the maximum only the ZERO
        // mutant exists, and `value + 1` would overflow unchecked.
        let max = Expr::Literal(Literal::I64(i64::MAX), Span::new(0, 1));
        let found = mutants(&max);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].operator, "ZERO");
    }

    #[test]
    fn the_campaign_operators_are_registered() {
        for name in ["OPT", "TRY", "MOV", "ARM", "DEL"] {
            assert!(
                OPERATORS.iter().any(|(op, _)| *op == name),
                "{name} must be in the operator inventory"
            );
        }
    }
}
