select p.label from payments p join customers c on p.customer_id = c.id and p.label is not null and exists (select 1) cross join (values (1)) x(i)
