select s.x from o join lateral (select o.a as x from u group by grouping sets ((o.a), ())) s on true
