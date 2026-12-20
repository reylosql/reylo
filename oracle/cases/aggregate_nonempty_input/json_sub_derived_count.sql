select json_build_object('largest', (select max(n) from (select count(*) as n from orders) s where n > 1000)) as j
