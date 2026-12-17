select o.id, g.a from orders o left join rows from (generate_series(1, 2), generate_series(3, 4)) as g(a, b) on g.a = o.customer_id + 100 where g.num_nonnulls >= 0
