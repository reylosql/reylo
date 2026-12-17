select o.id, g.ordinality as n from orders o left join generate_series(1, 2) with ordinality as g on g.g = o.customer_id + 100 where g.num_nonnulls >= 0
