SELECT sum(if(toHour(now()) < 12, c0, 0)) AS total FROM t1_3
