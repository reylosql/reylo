select id from orders where customer_id = :c or id = (select max(id) from orders where customer_id = :c)
