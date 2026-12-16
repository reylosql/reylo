with v (x) as (values (1)), w as (select x from v) select max(x) as m from w
