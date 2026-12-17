select json_object('paid', sum(amt)) as o from sales where amt is not null group by store
