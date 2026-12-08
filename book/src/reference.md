# The language reference

Generated from the standard library by `scripts/book-reference.sh`.
Every signature here is the one the compiler checks a program against;
the CI job regenerates the page and fails when it differs.

The standard library is documented in [the reference page](stdlib.md).

## The standard library

### `JSON`

- `fn escape(string text) -> string`
- `fn quote(string text) -> string`
### `alloc`

- `fn alloc(*mut GlobalAllocator self, int count) -> *mut int`
- `fn free(*mut GlobalAllocator self, *mut int pointer) -> void`
- `fn alloc_one(int value) -> *mut int`
- `fn alloc_zeroed(int count) -> *mut int`
- `fn global_alloc(int count) -> *mut int`
- `fn global_alloc_value() -> GlobalAllocator`
- `fn global_allocator() -> int`
- `fn global_free(*mut int pointer) -> void`
### `arc`

- `fn clone_arc(Arc value) -> Arc`
- `fn downgrade_arc(Arc value) -> ArcWeak`
- `fn make_arc(int value) -> Arc`
- `fn read_arc(Arc value) -> Option[int]`
- `fn release_arc(Arc value) -> void`
- `fn release_arc_weak(ArcWeak value) -> void`
- `fn strong_arc(Arc value) -> int`
- `fn upgrade_arc_weak(ArcWeak value) -> Option[int]`
- `fn weak_count_arc(Arc value) -> int`
### `args`

- `fn all() -> []string`
- `fn flag(string name) -> bool`
- `fn nth(int index) -> Option[string]`
### `atomic`

- `fn compare_exchange(AtomicBool self, bool expected, bool desired, Ordering success, Ordering failure) -> bool`
- `fn load(AtomicBool self, Ordering ordering) -> bool`
- `fn store(AtomicBool self, bool value, Ordering ordering) -> void`
- `fn compare_exchange(AtomicI64 self, int expected, int desired, Ordering success, Ordering failure) -> int`
- `fn fetch_add(AtomicI64 self, int value, Ordering ordering) -> int`
- `fn load(AtomicI64 self, Ordering ordering) -> int`
- `fn store(AtomicI64 self, int value, Ordering ordering) -> void`
- `fn compare_exchange(AtomicPtr self, int expected, int desired, Ordering success, Ordering failure) -> int`
- `fn load(AtomicPtr self, Ordering ordering) -> int`
- `fn store(AtomicPtr self, int value, Ordering ordering) -> void`
- `fn compare_exchange(AtomicU64 self, int expected, int desired, Ordering success, Ordering failure) -> int`
- `fn fetch_add(AtomicU64 self, int value, Ordering ordering) -> int`
- `fn load(AtomicU64 self, Ordering ordering) -> int`
- `fn store(AtomicU64 self, int value, Ordering ordering) -> void`
- `fn atomic_bool(bool initial) -> AtomicBool`
- `fn atomic_i64(int initial) -> AtomicI64`
- `fn atomic_ptr(int initial) -> AtomicPtr`
- `fn atomic_u64(int initial) -> AtomicU64`
- `fn code(Ordering ordering) -> int`
### `cancel`

- `fn compare_exchange(AtomicBool self, bool expected, bool desired, Ordering success, Ordering failure) -> bool`
- `fn load(AtomicBool self, Ordering ordering) -> bool`
- `fn store(AtomicBool self, bool value, Ordering ordering) -> void`
- `fn compare_exchange(AtomicI64 self, int expected, int desired, Ordering success, Ordering failure) -> int`
- `fn fetch_add(AtomicI64 self, int value, Ordering ordering) -> int`
- `fn load(AtomicI64 self, Ordering ordering) -> int`
- `fn store(AtomicI64 self, int value, Ordering ordering) -> void`
- `fn compare_exchange(AtomicPtr self, int expected, int desired, Ordering success, Ordering failure) -> int`
- `fn load(AtomicPtr self, Ordering ordering) -> int`
- `fn store(AtomicPtr self, int value, Ordering ordering) -> void`
- `fn compare_exchange(AtomicU64 self, int expected, int desired, Ordering success, Ordering failure) -> int`
- `fn fetch_add(AtomicU64 self, int value, Ordering ordering) -> int`
- `fn load(AtomicU64 self, Ordering ordering) -> int`
- `fn store(AtomicU64 self, int value, Ordering ordering) -> void`
- `fn cancel(StopToken self) -> void`
- `fn cancelled(StopToken self) -> bool`
- `fn atomic_bool(bool initial) -> AtomicBool`
- `fn atomic_i64(int initial) -> AtomicI64`
- `fn atomic_ptr(int initial) -> AtomicPtr`
- `fn atomic_u64(int initial) -> AtomicU64`
- `fn code(Ordering ordering) -> int`
- `fn token() -> StopToken`
### `casing`

- `fn eq_ignore_ascii_case(string a, string b) -> bool`
- `fn fold_ascii(int code) -> int`
- `fn is_ascii_alpha(char value) -> bool`
- `fn is_ascii_lower(char value) -> bool`
- `fn is_ascii_upper(char value) -> bool`
- `fn to_ascii_lower(string text) -> string`
- `fn to_ascii_upper(string text) -> string`
### `collections`

- `fn next(*mut Chunks self) -> Option[(int, int)]`
- `fn next(*mut Windows self) -> Option[(int, int)]`
- `fn chunks_of(int len, int size) -> Chunks`
- `fn deque_back[T]([]T items) -> QPop[T]`
- `fn deque_front[T]([]T items) -> QPop[T]`
- `fn deque_new[T]() -> Deque[T]`
- `fn deque_pop_back[T]([]T items) -> QPop[T]`
- `fn deque_pop_front[T]([]T items) -> QPop[T]`
- `fn deque_push_back[T]([]T items, T value) -> []T`
- `fn deque_push_front[T]([]T items, T value) -> []T`
- `fn int_sort_insert([]int items, int value) -> []int`
- `fn map_new[K, V]() -> Map[K, V]`
- `fn pq_new[T]() -> PriorityQueue[T]`
- `fn pq_order(int order, int left_seq, int right_seq) -> bool`
- `fn queue_peek[T]([]T items) -> QPop[T]`
- `fn queue_pop[T]([]T items, fn(T, T) -> int cmp) -> QPop[T]`
- `fn queue_push[T]([]T items, T value, fn(T, T) -> int cmp) -> []T`
- `fn set_buckets(int capacity) -> []int`
- `fn set_contains[T]([]T items, T value) -> QHas[T]`
- `fn set_insert[T]([]T items, T value) -> []T`
- `fn set_new[T]() -> Set[T]`
- `fn set_remove[T]([]T items, T value) -> []T`
- `fn vec_new[T]() -> Vec[T]`
- `fn windows_of(int len, int size) -> Windows`
### `convert`

- `fn bool_to_string(bool value) -> string`
- `fn ceil(float value) -> int`
- `fn err_float() -> Result[float, ConvertError]`
- `fn err_int() -> Result[int, ConvertError]`
- `fn float_to_string(float value) -> string`
- `fn floor(float value) -> int`
- `fn int_to_string(int value) -> string`
- `fn ok_float(float value) -> Result[float, ConvertError]`
- `fn ok_int(int value) -> Result[int, ConvertError]`
- `fn parse_bool(string text) -> Result[bool, ConvertError]`
- `fn parse_float(string text) -> Result[float, ConvertError]`
- `fn parse_int(string text) -> Result[int, ConvertError]`
- `fn parse_radix(string text, int radix) -> Result[int, ConvertError]`
- `fn round(float value) -> int`
- `fn trunc(float value) -> int`
- `fn try_from_bool(string text) -> Result[bool, ConvertError]`
- `fn try_from_float(float value) -> Result[int, ConvertError]`
- `fn try_from_int(string text) -> Result[int, ConvertError]`
### `crypto`

- `fn aead_lock_hex(string key, string nonce, string ad, string message) -> Result[string, CryptoError]`
- `fn aead_unlock_hex(string key, string nonce, string ad, string combined) -> Result[string, CryptoError]`
- `fn answer(string value) -> Result[string, CryptoError]`
- `fn answer_or_invalid(string value) -> Result[string, CryptoError]`
- `fn argon2id_hex(string password, string salt, int iterations, int lanes, int memory_kib, int hash_bytes) -> Result[string, CryptoError]`
- `fn compress_gzip_hex(string data) -> Result[string, CryptoError]`
- `fn compress_zlib_hex(string data, int level) -> Result[string, CryptoError]`
- `fn compress_zstd_hex(string data, int level) -> Result[string, CryptoError]`
- `fn crypto_describe(CryptoError error) -> string`
- `fn decompress_gzip_hex(string packed, int max_bytes) -> Result[string, CryptoError]`
- `fn decompress_zlib_hex(string packed, int max_bytes) -> Result[string, CryptoError]`
- `fn decompress_zstd_hex(string packed, int max_bytes) -> Result[string, CryptoError]`
- `fn ed25519_check(string signature, string public_key, string message) -> Result[bool, CryptoError]`
- `fn ed25519_key_pair_hex(string seed) -> Result[string, CryptoError]`
- `fn ed25519_sign_hex(string secret, string message) -> Result[string, CryptoError]`
- `fn hkdf_sha512_hex(string ikm, string salt, string info, int length) -> Result[string, CryptoError]`
- `fn hmac_sha512_hex(string key, string message) -> Result[string, CryptoError]`
- `fn sha1_hex(string message) -> Result[string, CryptoError]`
- `fn sha3_256_hex(string message) -> Result[string, CryptoError]`
- `fn sha512_hex(string message) -> Result[string, CryptoError]`
- `fn verify16_hex(string left, string right) -> Result[bool, CryptoError]`
- `fn x25519_public_hex(string secret) -> Result[string, CryptoError]`
- `fn x25519_shared_hex(string secret, string public_key) -> Result[string, CryptoError]`
### `csv`

- `fn fields(string line) -> []string`
- `fn parse_rows(string text) -> []string`
- `fn record([]string fields) -> Result[string, CsvError]`
- `fn write([]string rows) -> string`
- `fn write_crlf([]string rows) -> string`
### `datetime`

- `fn add_days(DateTime at, int days) -> DateTime`
- `fn add_seconds(DateTime at, int seconds) -> DateTime`
- `fn bad_datetime() -> Result[DateTime, DateTimeError]`
- `fn char_at(string text, int index) -> Option[string]`
- `fn civil_from_days(int z) -> Parts`
- `fn days_from_civil(int year, int month, int day) -> int`
- `fn format(DateTime at, string format) -> string`
- `fn from_byte(int value) -> string`
- `fn from_bytes([]char data) -> Result[string, StringError]`
- `fn from_raw_bytes([]char data) -> string`
- `fn from_rfc3339(string text) -> Result[DateTime, DateTimeError]`
- `fn from_unix(int unix) -> DateTime`
- `fn join_list([]string parts, string sep) -> string`
- `fn ok_datetime(DateTime value) -> Result[DateTime, DateTimeError]`
- `fn pad_end(string text, int width, string pad) -> string`
- `fn pad_start(string text, int width, string pad) -> string`
- `fn parse(string text, string format) -> DateTime`
- `fn to_bytes(string text) -> []char`
- `fn to_rfc3339(DateTime at) -> string`
- `fn to_unix(DateTime at) -> int`
### `env`

- `fn get(string name) -> Option[string]`
- `fn name_of(string pair) -> string`
- `fn println_f64(float value) -> void`
- `fn println_i64(int value) -> void`
- `fn read_all() -> Result[string, io.Error]`
- `fn set(string name, string value) -> Result[int, io.Error]`
- `fn unset(string name) -> Result[int, io.Error]`
- `fn vars() -> []string`
- `fn write_stderr(string text) -> void`
### `format`

- `fn align_code(int b) -> int`
- `fn describe_format(FormatError error) -> string`
- `fn fixed(float value, int precision) -> string`
- `fn format_dynamic(string spec, []string args) -> Result[string, FormatError]`
- `fn is_align(int b) -> bool`
- `fn pad_center(string text, int width, string fill) -> string`
- `fn pad_left(string text, int width, string fill) -> string`
- `fn pad_right(string text, int width, string fill) -> string`
- `fn validate_format(string spec, int arg_count) -> int`
### `fs`

- `fn as_result(int status) -> Result[int, io.Error]`
- `fn copy(string src, string dst) -> Result[int, io.Error]`
- `fn create_dir(string path) -> Result[int, io.Error]`
- `fn create_dir_all(string path) -> Result[int, io.Error]`
- `fn exists(string path) -> bool`
- `fn field_int(string text) -> int`
- `fn metadata(string path) -> Result[Metadata, io.Error]`
- `fn println_f64(float value) -> void`
- `fn println_i64(int value) -> void`
- `fn read_all() -> Result[string, io.Error]`
- `fn read_dir(string path) -> Result[[]string, io.Error]`
- `fn record_ok(string record) -> bool`
- `fn remove_dir(string path) -> Result[int, io.Error]`
- `fn remove_file(string path) -> Result[int, io.Error]`
- `fn rename(string old_path, string new_path) -> Result[int, io.Error]`
- `fn write_stderr(string text) -> void`
### `glob`

- `fn glob_matches(string pattern, string path) -> bool`
- `fn in_class(string class, char next) -> bool`
- `fn matches_here(string pattern, string path, int at, int start) -> bool`
- `fn same_char(char a, char b) -> bool`
### `hash`

- `fn fnv1a64([]char data) -> int`
- `fn fnv_offset() -> int`
- `fn fnv_prime() -> int`
- `fn k_at(int index) -> int`
- `fn mask32() -> int`
- `fn rotr32(int x, int n) -> int`
- `fn sha256([]char data) -> []char`
- `fn xx_lshr(int value, int n) -> int`
- `fn xx_merge_round(int seed, int lane) -> int`
- `fn xx_prime64_1() -> int`
- `fn xx_prime64_2() -> int`
- `fn xx_prime64_3() -> int`
- `fn xx_prime64_4() -> int`
- `fn xx_prime64_5() -> int`
- `fn xx_rotl(int value, int n) -> int`
- `fn xx_round(int seed, int input) -> int`
- `fn xxhash64([]char data) -> int`
### `io`

- `fn println_f64(float value) -> void`
- `fn println_i64(int value) -> void`
- `fn read_all() -> Result[string, io.Error]`
- `fn write_stderr(string text) -> void`
### `iter`

- `fn is_done[T](Option[T] next) -> bool`
### `iter_adapters`

- `fn next(*mut Chunks self) -> Option[(int, int)]`
- `fn next(*mut Windows self) -> Option[(int, int)]`
- `fn chain[A]([]A left, []A right, fn(A) -> void visit) -> PairSeq[A, A]`
- `fn chain_of[T]([]T left, []T right) -> Chain[T]`
- `fn chunks[T]([]T items, int size, fn(int, int) -> void visit) -> []T`
- `fn chunks_of(int len, int size) -> Chunks`
- `fn enumerate[T]([]T items, fn(int, T) -> void visit) -> []T`
- `fn enumerate_of[T]([]T values) -> Enumerate[T]`
- `fn rev[T]([]T items, fn(T) -> void visit) -> []T`
- `fn rev_of[T]([]T values) -> Rev[T]`
- `fn skip[T]([]T items, int count, fn(T) -> void visit) -> []T`
- `fn skip_of[T]([]T values, int count) -> Skip[T]`
- `fn take[T]([]T items, int count, fn(T) -> void visit) -> []T`
- `fn take_of[T]([]T values, int count) -> Take[T]`
- `fn windows[T]([]T items, int size, fn(int, int) -> void visit) -> []T`
- `fn windows_of(int len, int size) -> Windows`
- `fn zip[A, B]([]A left, []B right, fn(A, B) -> void visit) -> PairSeq[A, B]`
- `fn zip_of[A, B]([]A left, []B right) -> Zip[A, B]`
### `json_scan`

- `fn free(TokenList self) -> void`
- `fn len(TokenList self) -> int`
- `fn at(TokenList events, int index) -> Option[Event]`
- `fn at_word(string text, int start, string word) -> bool`
- `fn check_tokens(string text, Limits limits) -> Option[StreamError]`
- `fn kind_of(int stored) -> Token`
- `fn minify(string text) -> Result[string, JsonError]`
- `fn scan_number(string text, int start) -> int`
- `fn scan_string(string text, int start) -> int`
- `fn tokens(string text, Limits limits) -> Result[TokenList, StreamError]`
- `fn validate(string text) -> Result[int, JsonError]`
### `json_value`

- `fn append_codepoint(string out, int cp) -> string`
- `fn at_word(string text, int start, string word) -> bool`
- `fn bool_value(JsonDoc doc, int node) -> Option[bool]`
- `fn column_at(string text, int byte) -> int`
- `fn count(JsonDoc doc) -> int`
- `fn decode_string(string text, int start, int end) -> string`
- `fn describe(DocError error) -> string`
- `fn emit_doc(JsonDoc doc) -> string`
- `fn emit_node(JsonDoc doc, int index) -> string`
- `fn emit_stream_node(JsonDoc doc, int index, fn(string) -> void sink) -> void`
- `fn escape(string text) -> string`
- `fn first_child(JsonDoc doc, int node) -> int`
- `fn float_value(JsonDoc doc, int node) -> Option[float]`
- `fn free_doc(JsonDoc doc) -> void`
- `fn get_doc(JsonDoc doc, int node, string wanted) -> Option[int]`
- `fn hex4(string text, int start) -> int`
- `fn int_value(JsonDoc doc, int node) -> Option[int]`
- `fn invalid_at(string text, int byte) -> DocError`
- `fn is_scalar(JsonDoc doc, int node) -> bool`
- `fn json_hex_value(int byte) -> int`
- `fn key(JsonDoc doc, int index) -> string`
- `fn kind(JsonDoc doc, int index) -> int`
- `fn line_at(string text, int byte) -> int`
- `fn next_child(JsonDoc doc, int node, int after) -> int`
- `fn parent_doc(JsonDoc doc, int index) -> int`
- `fn parse_doc(string text) -> Result[JsonDoc, DocError]`
- `fn parse_with_doc(string text, DocLimits limits) -> Result[JsonDoc, DocError]`
- `fn quote(string text) -> string`
- `fn scan_number(string text, int start) -> int`
- `fn scan_string(string text, int start) -> int`
- `fn valid_escapes(string text, int start, int end) -> bool`
- `fn validate(string text, DocLimits limits) -> Option[DocError]`
- `fn value(JsonDoc doc, int index) -> Option[string]`
- `fn write_stream(JsonDoc doc, fn(string) -> void sink) -> void`
### `log`

- `fn error(string message) -> void`
- `fn info(string message) -> void`
### `math`

- `fn abs(int n) -> int`
- `fn max(int left, int right) -> int`
- `fn min(int left, int right) -> int`
- `fn pow(int base, int exponent) -> int`
- `fn sqrt(float x) -> float`
### `metrics`

- `fn counter_add(string name, int value) -> void`
- `fn gauge_set(string name, int value) -> void`
### `mime`

- `fn describe_mime(MimeError error) -> string`
- `fn essence(Mime mime) -> string`
- `fn find_from(string text, string needle, int start) -> int`
- `fn is_json(Mime mime) -> bool`
- `fn is_text(Mime mime) -> bool`
- `fn matches_media(Mime mime, string text, string pattern) -> bool`
- `fn param(string text, string key) -> Option[string]`
- `fn parse_media_type(string text) -> Result[Mime, MimeError]`
- `fn trim_mime(string text) -> string`
### `mpmc`

- `fn consume(Channel[int] jobs, int count) -> int`
- `fn produce(Channel[int] jobs, int base, int count) -> void`
### `normalize`

- `fn eq_ignore_case(string a, string b) -> bool`
- `fn fold(string text) -> string`
- `fn nfc(string text) -> string`
- `fn nfd(string text) -> string`
- `fn nfkc(string text) -> string`
- `fn nfkd(string text) -> string`
### `observability`

- `fn emit(fn(string) -> void writer, string level, string message) -> void`
- `fn emit_stderr(string level, string message) -> void`
- `fn escape(string text) -> string`
- `fn event_json(string level, string message) -> string`
- `fn level_text(Level level) -> string`
- `fn metric(fn(string) -> void writer, string name, string kind, string value, string labels) -> void`
- `fn metric_json(string name, string kind, string value, string labels) -> string`
- `fn quote(string text) -> string`
- `fn stderr_sink(string line) -> void`
- `fn trace(fn(string) -> void writer, string trace_id, string span_id, string parent_id, string operation, int duration_us) -> void`
- `fn trace_json(string trace_id, string span_id, string parent_id, string operation, int duration_us) -> string`
### `ordered_map`

- `fn ordered_free(OMap map) -> void`
- `fn ordered_get(OMap map, string key) -> OLookup`
- `fn ordered_key(OMap map, int index) -> Option[string]`
- `fn ordered_len(OMap map) -> int`
- `fn ordered_new() -> OMap`
- `fn ordered_remove(OMap map, string key) -> OMap`
- `fn ordered_set(OMap map, string key, string new_value) -> OMap`
- `fn ordered_touch(OMap map, string key, string value) -> OMap`
- `fn ordered_value(OMap map, int index) -> Option[string]`
### `os`

- `fn close(Library self) -> int`
- `fn symbol(Library self, string name) -> Result[int, string]`
- `fn arch() -> Arch`
- `fn open(string path) -> Result[Library, string]`
- `fn pid() -> int`
- `fn platform() -> Platform`
### `par_iter`

- `fn collect([]int values, int workers) -> []int`
- `fn filter([]int values, int workers, fn(int) -> bool keep) -> []int`
- `fn identity(int value) -> int`
- `fn map([]int values, int workers, fn(int) -> int transform) -> []int`
- `fn par_fold([]int values, int workers, int initial, fn(int, int) -> int combine) -> int`
- `fn range_filter_worker(Channel[[]int] jobs, Channel[[]int] out, fn(int) -> bool keep) -> void`
- `fn range_fold_worker(Channel[[]int] jobs, Channel[int] out, fn(int, int) -> int combine, int initial) -> void`
- `fn range_map_worker(Channel[[]int] jobs, Channel[[]int] out, fn(int) -> int transform) -> void`
- `fn sum([]int values, int workers) -> int`
### `path`

- `fn absolute(string path) -> Result[string, io.Error]`
- `fn basename(string path) -> string`
- `fn dirname(string path) -> string`
- `fn extension(string path) -> string`
- `fn file_stem(string path) -> string`
- `fn is_absolute(string path) -> bool`
- `fn join(string left, string right) -> string`
- `fn last_dot(string text) -> int`
- `fn last_separator(string text) -> int`
- `fn normalize(string path) -> string`
- `fn parent(string path) -> Option[string]`
- `fn println_f64(float value) -> void`
- `fn println_i64(int value) -> void`
- `fn read_all() -> Result[string, io.Error]`
- `fn strip_leading(string text) -> string`
- `fn strip_trailing(string text) -> string`
- `fn write_stderr(string text) -> void`
### `process`

- `fn char_at(string text, int index) -> Option[string]`
- `fn child_from(string body) -> Child`
- `fn from_byte(int value) -> string`
- `fn from_bytes([]char data) -> Result[string, StringError]`
- `fn from_raw_bytes([]char data) -> string`
- `fn header_int(string text) -> int`
- `fn join_list([]string parts, string sep) -> string`
- `fn pad_end(string text, int width, string pad) -> string`
- `fn pad_start(string text, int width, string pad) -> string`
- `fn println_f64(float value) -> void`
- `fn println_i64(int value) -> void`
- `fn read_all() -> Result[string, io.Error]`
- `fn run([]string argv) -> Result[Child, io.Error]`
- `fn run_in([]string argv, string cwd) -> Result[Child, io.Error]`
- `fn run_with([]string argv, []string env, string cwd) -> Result[Child, io.Error]`
- `fn to_bytes(string text) -> []char`
- `fn write_stderr(string text) -> void`
### `rand`

- `fn csprng_bytes(int count) -> Result[[]char, CsprngError]`
- `fn deterministic() -> bool`
- `fn fill(int count) -> []char`
- `fn range(int lo, int hi) -> int`
- `fn shuffle([]char data) -> void`
- `fn u64() -> int`
### `rc`

- `fn clone_rc(Rc value) -> Rc`
- `fn downgrade_rc(Rc value) -> Weak`
- `fn make_rc(int value) -> Rc`
- `fn read_rc(Rc value) -> Option[int]`
- `fn release_rc(Rc value) -> void`
- `fn release_weak(Weak value) -> void`
- `fn strong_rc(Rc value) -> int`
- `fn upgrade_weak(Weak value) -> Option[int]`
- `fn weak_count_rc(Rc value) -> int`
### `regex`

- `fn atom_after(string pattern, int pos) -> int`
- `fn atom_matches(string pattern, int pos, string text, int t) -> bool`
- `fn class_holds(string body, int byte) -> bool`
- `fn close_paren(string pattern, int open) -> int`
- `fn compile(string pattern) -> Result[Regex, RegexError]`
- `fn escape_holds(int code, int byte) -> bool`
- `fn escape_is_class(int code) -> bool`
- `fn find(Regex rx, string text) -> Option[Match]`
- `fn find_all(Regex rx, string text) -> []string`
- `fn is_match(Regex rx, string text) -> bool`
- `fn is_meta(int code) -> bool`
- `fn match_arm_end(string pattern, string text, int t, int depth) -> int`
- `fn match_rest(string pattern, string text, int pos, int t, int depth) -> int`
- `fn replace_all(Regex rx, string text, string replacement) -> string`
- `fn split_alternatives(string pattern) -> []string`
### `select`

- `fn first(Channel[int] left, Channel[int] right) -> int`
- `fn try_first(Channel[int] left, Channel[int] right) -> int`
- `fn try_with_timeout(Channel[int] left, Channel[int] right, Channel[int] tick) -> int`
- `fn with_timeout(Channel[int] left, Channel[int] right, Channel[int] tick) -> int`
### `semver`

- `fn all_digits(string text) -> bool`
- `fn compare(Semver a, Semver b) -> int`
- `fn compare_identifier(string a, string b) -> int`
- `fn component([]string parts, int index) -> Result[int, SemverError]`
- `fn describe_semver(SemverError error) -> string`
- `fn parse_version(string text) -> Result[Semver, SemverError]`
- `fn semver_find_from(string text, string needle, int start) -> int`
- `fn to_string(Semver version) -> string`
- `fn valid_identifiers(string text, bool no_leading_zero) -> bool`
### `string`

- `fn char_at(string text, int index) -> Option[string]`
- `fn from_byte(int value) -> string`
- `fn from_bytes([]char data) -> Result[string, StringError]`
- `fn from_raw_bytes([]char data) -> string`
- `fn join_list([]string parts, string sep) -> string`
- `fn pad_end(string text, int width, string pad) -> string`
- `fn pad_start(string text, int width, string pad) -> string`
- `fn to_bytes(string text) -> []char`
### `sync`

- `fn compare_exchange(AtomicBool self, bool expected, bool desired, Ordering success, Ordering failure) -> bool`
- `fn load(AtomicBool self, Ordering ordering) -> bool`
- `fn store(AtomicBool self, bool value, Ordering ordering) -> void`
- `fn compare_exchange(AtomicI64 self, int expected, int desired, Ordering success, Ordering failure) -> int`
- `fn fetch_add(AtomicI64 self, int value, Ordering ordering) -> int`
- `fn load(AtomicI64 self, Ordering ordering) -> int`
- `fn store(AtomicI64 self, int value, Ordering ordering) -> void`
- `fn compare_exchange(AtomicPtr self, int expected, int desired, Ordering success, Ordering failure) -> int`
- `fn load(AtomicPtr self, Ordering ordering) -> int`
- `fn store(AtomicPtr self, int value, Ordering ordering) -> void`
- `fn compare_exchange(AtomicU64 self, int expected, int desired, Ordering success, Ordering failure) -> int`
- `fn fetch_add(AtomicU64 self, int value, Ordering ordering) -> int`
- `fn load(AtomicU64 self, Ordering ordering) -> int`
- `fn store(AtomicU64 self, int value, Ordering ordering) -> void`
- `fn wait(Barrier self) -> int`
- `fn generation(Condvar self) -> int`
- `fn signal(Condvar self) -> void`
- `fn wait(Condvar self, int observed) -> void`
- `fn enter(Once self) -> bool`
- `fn read(RwLock self) -> void`
- `fn unlock(RwLock self) -> void`
- `fn write(RwLock self) -> void`
- `fn atomic_bool(bool initial) -> AtomicBool`
- `fn atomic_i64(int initial) -> AtomicI64`
- `fn atomic_ptr(int initial) -> AtomicPtr`
- `fn atomic_u64(int initial) -> AtomicU64`
- `fn barrier(int parties) -> Barrier`
- `fn code(Ordering ordering) -> int`
- `fn condvar() -> Condvar`
- `fn mutex_value[T](T initial) -> MutexValue[T]`
- `fn once() -> Once`
- `fn rwlock() -> RwLock`
### `term`

- `fn bold() -> string`
- `fn clear_screen() -> string`
- `fn color(string name) -> string`
- `fn disabled() -> bool`
- `fn esc() -> string`
- `fn is_tty() -> bool`
- `fn move_to(int row, int column) -> string`
- `fn no_color_set() -> bool`
- `fn reset() -> string`
- `fn sgr_code(string name) -> int`
- `fn term_is_dumb() -> bool`
### `text`

- `fn base64_bad_at(string text) -> int`
- `fn base64_decode(string text) -> Result[[]char, TextError]`
- `fn base64_digit(int value) -> char`
- `fn base64_encode([]char data) -> string`
- `fn base64_value(char next) -> int`
- `fn base64url_decode(string text) -> Result[[]char, TextError]`
- `fn base64url_encode([]char data) -> string`
- `fn char_at(string text, int index) -> Option[string]`
- `fn describe_text(TextError error) -> string`
- `fn from_byte(int value) -> string`
- `fn from_bytes([]char data) -> Result[string, StringError]`
- `fn from_raw_bytes([]char data) -> string`
- `fn hex_bad_at(string text) -> int`
- `fn hex_decode(string text) -> Result[[]char, TextError]`
- `fn hex_digit(int value) -> char`
- `fn hex_encode([]char data) -> string`
- `fn join_list([]string parts, string sep) -> string`
- `fn pad_end(string text, int width, string pad) -> string`
- `fn pad_start(string text, int width, string pad) -> string`
- `fn text_hex_value(char next) -> int`
- `fn to_bytes(string text) -> []char`
### `time`

- `fn monotonic_ns() -> int`
- `fn now_unix_ns() -> int`
### `toml`

- `fn bare_key(string text) -> bool`
- `fn count_toml(TomlDoc doc) -> int`
- `fn describe_toml(TomlError error) -> string`
- `fn emit_toml(TomlDoc doc) -> string`
- `fn free_toml(TomlDoc doc) -> void`
- `fn get_toml(TomlDoc doc, string section, string key) -> Option[int]`
- `fn key_of_toml(TomlDoc doc, int index) -> string`
- `fn kind_of_toml(TomlDoc doc, int index) -> int`
- `fn parse_toml(string text) -> Result[TomlDoc, TomlError]`
- `fn section_of_toml(TomlDoc doc, int index) -> string`
- `fn trim_toml(string text) -> string`
- `fn validate_toml(string text) -> int`
- `fn value_kind(string text) -> int`
- `fn value_of_toml(TomlDoc doc, int index) -> Option[string]`
### `url`

- `fn authority_of(Url url) -> string`
- `fn describe_url(UrlError error) -> string`
- `fn directory_of(string path, int last_slash) -> string`
- `fn index_of_or(string text, string needle) -> int`
- `fn is_scheme(string text) -> bool`
- `fn last_index(string text, string needle) -> int`
- `fn origin(Url url) -> string`
- `fn parse_url(string text) -> Result[Url, UrlError]`
- `fn percent_decode(string text) -> Result[string, UrlError]`
- `fn port_of(string authority, int colon) -> int`
- `fn query_suffix(string query) -> string`
- `fn remove_dot_segments(string path) -> string`
- `fn resolve(string base, string reference) -> Result[string, UrlError]`
- `fn url_find_from(string text, string needle, int start) -> int`
- `fn url_hex_value(char digit) -> int`
### `uuid`

- `fn csprng_bytes(int count) -> Result[[]char, CsprngError]`
- `fn deterministic() -> bool`
- `fn fill(int count) -> []char`
- `fn format_bytes([]char bytes) -> Result[string, UuidError]`
- `fn hex_digit(int value) -> char`
- `fn hex_encode([]char bytes) -> Result[string, UuidError]`
- `fn is_valid(string value) -> bool`
- `fn monotonic_ns() -> int`
- `fn nil() -> string`
- `fn now_unix_ns() -> int`
- `fn ok_text(string text) -> Result[string, UuidError]`
- `fn range(int lo, int hi) -> int`
- `fn shuffle([]char data) -> void`
- `fn u64() -> int`
- `fn uuid_error(UuidError problem) -> Result[string, UuidError]`
- `fn v4() -> Result[string, UuidError]`
- `fn v7() -> Result[string, UuidError]`
### `width`

- `fn is_narrow(string text) -> bool`
- `fn width(string text) -> int`
### `xml`

- `fn count_xml(XmlDoc doc) -> int`
- `fn decode_entities(string text) -> string`
- `fn depth_of_xml(XmlDoc doc, int index) -> int`
- `fn describe_xml(XmlError error) -> string`
- `fn emit_xml(XmlDoc doc) -> string`
- `fn find_from_xml(string text, string needle, int start) -> int`
- `fn find_xml(XmlDoc doc, string wanted) -> Option[int]`
- `fn free_xml(XmlDoc doc) -> void`
- `fn name_of_xml(XmlDoc doc, int index) -> string`
- `fn parse_xml(string text) -> Result[XmlDoc, XmlError]`
- `fn root_name(XmlDoc doc) -> string`
- `fn text_of_xml(XmlDoc doc, int index) -> Option[string]`
- `fn trim_xml(string text) -> string`
- `fn valid_name(string text) -> bool`
- `fn validate_xml(string text) -> int`
### `yaml`

- `fn count_yaml(YamlDoc doc) -> int`
- `fn describe_yaml(YamlError error) -> string`
- `fn emit_yaml(YamlDoc doc) -> string`
- `fn free_yaml(YamlDoc doc) -> void`
- `fn get_yaml(YamlDoc doc, string wanted) -> Option[int]`
- `fn indent_of_yaml(YamlDoc doc, int index) -> int`
- `fn key_of_yaml(YamlDoc doc, int index) -> string`
- `fn kind_of_yaml(YamlDoc doc, int index) -> int`
- `fn leading_spaces(string text) -> int`
- `fn line_kind(string content) -> int`
- `fn parse_yaml(string text) -> Result[YamlDoc, YamlError]`
- `fn scalar_kind(string text) -> int`
- `fn trim_yaml(string text) -> string`
- `fn validate_yaml(string text) -> int`
- `fn value_of_yaml(YamlDoc doc, int index) -> Option[string]`
### `zone`

- `fn add_days(DateTime at, int days) -> DateTime`
- `fn add_seconds(DateTime at, int seconds) -> DateTime`
- `fn bad_datetime() -> Result[DateTime, DateTimeError]`
- `fn char_at(string text, int index) -> Option[string]`
- `fn civil_from_days(int z) -> Parts`
- `fn days_from_civil(int year, int month, int day) -> int`
- `fn format(DateTime at, string format) -> string`
- `fn from_byte(int value) -> string`
- `fn from_bytes([]char data) -> Result[string, StringError]`
- `fn from_raw_bytes([]char data) -> string`
- `fn from_rfc3339(string text) -> Result[DateTime, DateTimeError]`
- `fn from_unix(int unix) -> DateTime`
- `fn in_zone(DateTime utc, string name) -> Option[DateTime]`
- `fn join_list([]string parts, string sep) -> string`
- `fn ok_datetime(DateTime value) -> Result[DateTime, DateTimeError]`
- `fn pad_end(string text, int width, string pad) -> string`
- `fn pad_start(string text, int width, string pad) -> string`
- `fn parse(string text, string format) -> DateTime`
- `fn shifted(DateTime utc, int offset) -> DateTime`
- `fn shifted_option(Option[int] offset, DateTime utc) -> Option[DateTime]`
- `fn to_bytes(string text) -> []char`
- `fn to_rfc3339(DateTime at) -> string`
- `fn to_unix(DateTime at) -> int`
- `fn zone_offset(string name, int unix) -> Option[int]`
