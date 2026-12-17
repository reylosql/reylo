SELECT CASE WHEN EXISTS (SELECT 1 FROM t2_996) THEN [toDate({p:String})] WHEN {p:String} = '' THEN [toDate('')] WHEN {p:String} NOT LIKE '%-%' THEN [today()] END AS a
