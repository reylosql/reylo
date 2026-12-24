with n as (select 1 as v) select x.v from (with n as (select tier as v from tenant) select v from n) x
