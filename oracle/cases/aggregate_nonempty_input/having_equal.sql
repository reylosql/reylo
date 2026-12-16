select sum(id) as s, json_agg(id) as j from customers having count(distinct tier) = 2
