select o.id, num_nonnulls.id as pid from orders o left join lateral payments_of(o.customer_id) as num_nonnulls on num_nonnulls.id > 100 where num_nonnulls.num_nonnulls >= 0
