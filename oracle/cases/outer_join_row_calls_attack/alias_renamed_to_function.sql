select o.id, p.id as pid from orders o left join payments as p(id, customer_id, nn) on p.customer_id = o.customer_id and p.id > 100 where p.nn is not null
