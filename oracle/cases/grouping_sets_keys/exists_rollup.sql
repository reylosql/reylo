select o.a from o where exists (select 1 from u group by rollup (o.a))
