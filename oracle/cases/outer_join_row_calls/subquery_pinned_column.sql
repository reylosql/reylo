select c.id from (select customer_id from payments where id = 1) p join customers c on c.id = p.customer_id
