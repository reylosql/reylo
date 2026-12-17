select sum(amt) as total, json_arrayagg(sku) as skus from sales having count(amt) between 1 and 9
