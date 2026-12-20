select o.id, p.id as pid from orders o left join (select id, customer_id, format, (select nullif(label, '')::label) from payments) p on false where p.label is not null
