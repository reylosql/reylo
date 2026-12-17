select o.id, p.id as pid from payments p right join orders o on p.customer_id = o.customer_id and p.id > 100 where p.nn is not null
