with w as (select id, customer_id from payments) select o.id, p.id as pid from orders o left join w p on p.customer_id = o.customer_id and p.id > 100 where p.customer_id is not null
