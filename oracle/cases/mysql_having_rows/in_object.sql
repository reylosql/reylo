select json_object('qty', sum(qty), 'ids', json_arrayagg(id), 'amounts', json_arrayagg(amt)) as doc from sales where qty > 4 having count(*) >= 1
