select o.id, payments.id as pid from orders o left join payments on payments.customer_id = o.customer_id and payments.id > 100 where payments.nn is not null
