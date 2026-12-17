select o.id, p.id as pid from orders o left join other.payments p on p.customer_id = o.customer_id and p.id > 100 where p.kind is not null
