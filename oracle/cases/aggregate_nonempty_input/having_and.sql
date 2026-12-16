select sum(id) as s, json_agg(id) as j from customers having max(tier) < 1000 and count(*) > 0
