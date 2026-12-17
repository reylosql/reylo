select o.id, pg_typeof.pid from orders o left join lateral pay_rows(o.customer_id) as pg_typeof on pg_typeof.pid > 100 where pg_typeof.pg_typeof is not null
