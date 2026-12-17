select o.id, m.id as pid from orders o left join "Mixed" m on m.customer_id = o.customer_id and m.id > 100 where m."Name" is not null
