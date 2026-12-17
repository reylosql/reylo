select o.id, p.id as pid from orders o left join payments p on p.customer_id = o.customer_id and p.id > 100 join customers c on c.id = p.customer_id where p.nn is not null
