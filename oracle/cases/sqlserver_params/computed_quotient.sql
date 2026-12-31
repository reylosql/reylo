with p as (select :pct / 100.0 as pct)
select o.id, o.total * (1 + p.pct) as taxed, o.total * (1 + isnull(:other / 100.0, 0)) as adjusted, isnull(-:budget / nullif(o.total, 0), o.total) as share from orders o cross join p
