select json_object('kind', kind, 'row', 'total', 'n', count(*)) as doc from payment group by kind with rollup
