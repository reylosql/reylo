select o.id, m.id as pid from orders o left join measurements m on m.customer_id = o.customer_id and m.id > 100 where m.nn is not null
