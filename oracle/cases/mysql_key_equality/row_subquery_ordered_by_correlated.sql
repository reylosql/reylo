select x.a from k x where (x.a, x.b) = (select p.a, p.a = x.a from k p order by 2 desc limit 1)
