select o.id, p.id as pid from orders o left join lateral payments_of(o.customer_id) as p on p.id > 100 where p.customer_id is not null
