select o.id, p.id as pid from orders o left join (select id, customer_id from payments) p on p.customer_id = o.customer_id and p.id > 100 where p.num_nonnulls >= 0
