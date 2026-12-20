select pg_typeof as v from public.customers
cross join lateral (select public.customers.* from public.customers as customers(pg_typeof)) p
cross join (values (null::int)) t(pg_typeof) where p.pg_typeof is not null
