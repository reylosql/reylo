select o.id, p.id as pid from orders o left join (select c.* as pg_typeof from customers c) p on false where p.pg_typeof is not null
