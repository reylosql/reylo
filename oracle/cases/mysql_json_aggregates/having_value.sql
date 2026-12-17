select json_object('paid', sum(amt), 'top', max(amt)) as o from sales group by store having count(amt) > 0
