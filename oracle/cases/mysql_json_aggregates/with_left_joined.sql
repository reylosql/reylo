with t as (select store, json_object('total', sum(qty)) as o from sales group by store) select u.id, t.o from stores u left join t on t.store = u.id
