SELECT CASE WHEN EXISTS (SELECT 1 FROM t2_996) THEN [1] WHEN {p:String} = '' THEN [CAST('a' AS Int64)] END AS a, toInt64({p:String}) AS n
