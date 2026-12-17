select sum(n) as s, json_agg(n) as j from (select count(*) as n from customers where tier > 1) c
