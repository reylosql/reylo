with p as (select customer_id from payments where id = 1) select c.id from p join customers c on c.id = p.customer_id
