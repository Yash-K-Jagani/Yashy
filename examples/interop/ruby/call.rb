require_relative "yashy_bridge"

functions = YashyBridge.load(ARGV[0])
puts functions.twice(21)
puts functions.is_even(4)
puts functions.negate(false)
