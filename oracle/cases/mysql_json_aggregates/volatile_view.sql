select json_object('paid', max(amt)) as o from uncertain group by store having count(amt) > 0
