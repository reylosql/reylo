with w as (select id, customer_id, format from payments) select o.id, p.id as pid from orders o left join w p on p.customer_id = o.customer_id and p.id > 100 where p.format is not null
