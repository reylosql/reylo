with recursive r (n, s) as (select 1, status from orders union all select n + 1, s || 'x' from r where n < 3) select s from r
