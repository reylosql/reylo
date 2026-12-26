with recursive r as (select 1 as n, 'a' as k union all select n + 1, k from r where n < 3) select n, k from r
