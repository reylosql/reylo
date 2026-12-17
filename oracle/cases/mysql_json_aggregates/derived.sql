select d.o from (select json_object('total', sum(qty)) as o from sales group by store) d
