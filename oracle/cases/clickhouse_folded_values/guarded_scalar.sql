SELECT if((SELECT count() FROM t2_3) = 1, ifNull((SELECT c0 FROM t2_3), toInt32(0)) + {delta:Int32}, toInt64(0)) AS adjusted
