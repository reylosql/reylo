select o.id, p.id as pid from orders o left join (select id, customer_id, format, (select label) from payments) p on p.id = o.id where p.label is not null
