select store, sum(amt) as total, json_arrayagg(id) as ids from sales group by store with rollup having count(amt) > 0
