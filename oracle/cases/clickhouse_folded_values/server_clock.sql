SELECT if(toHour(now()) < 12, count(), toUInt64(0)) AS c0 FROM t0_exists
