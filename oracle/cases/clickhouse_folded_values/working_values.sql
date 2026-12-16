SELECT CASE WHEN EXISTS (SELECT 1 FROM t2_996) THEN [toDate({p:String})] WHEN {p:String} < '2004-01-01' THEN [toDate('')] WHEN {p:String} NOT LIKE '%-%' THEN [today()] END AS a
