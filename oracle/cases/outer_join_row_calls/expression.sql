select o.id, p.id + 0 as pid from orders o left join payments p on p.customer_id = o.customer_id and p.id > 100 where p.num_nonnulls >= 0
