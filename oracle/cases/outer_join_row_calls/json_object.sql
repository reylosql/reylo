select o.id, json_build_object('pid', p.id) as j from orders o left join payments p on p.customer_id = o.customer_id and p.id > 100 where p.num_nonnulls >= 0
