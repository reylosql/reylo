select o.id, jt.n from orders o left join json_table('[1, 2]'::jsonb, '$[*]' columns (n int path '$')) as jt on jt.n = o.customer_id + 100 where jt.num_nonnulls >= 0
