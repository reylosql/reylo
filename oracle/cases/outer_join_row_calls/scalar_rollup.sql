select (select 1::int4)::int8, count(*) as n from orders group by rollup(int4)
