select sum(id) as s, json_agg(id) as j from customers having count(*) > 5 or count(id) >= 1
