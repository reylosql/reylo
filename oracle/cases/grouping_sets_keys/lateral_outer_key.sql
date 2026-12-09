select s.x from o, lateral (select o.a as x from u group by rollup (o.a)) s
