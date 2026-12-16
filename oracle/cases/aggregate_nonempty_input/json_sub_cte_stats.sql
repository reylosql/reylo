with stats as (select count(*) as n from orders) select json_build_object('avg', (select avg(n) from stats where n > 10)) as j
