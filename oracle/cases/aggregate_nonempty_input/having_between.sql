select sum(id) as s, json_agg(id) as j from customers having count(*) between 1 and 10
