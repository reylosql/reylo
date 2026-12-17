select json_object('store', store, 'total', sum(qty)) as o from sales group by store with rollup
