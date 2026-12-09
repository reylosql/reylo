SELECT CASE WHEN {p1:String} < {p2:String} THEN ({p3:Decimal(18, 4)} / toDecimal64('1.5', 4)) WHEN 1 = 1 THEN toDecimal64('1.5', 4) END AS c0, 1.5 AS c1, 1 AS c2, a1.c0 AS c3 FROM v1_174 AS a1
