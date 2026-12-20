select o.id, json_agg(json_build_object('pid', p.id)) filter (where p.num_nonnulls >= 0) as j from orders o left join payments p on p.customer_id = o.customer_id and p.id > 100 group by o.id
