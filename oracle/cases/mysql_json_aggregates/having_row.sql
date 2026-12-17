select json_object('total', sum(qty), 'paid', sum(amt)) as o from sales where id < 0 having count(*) > 0
