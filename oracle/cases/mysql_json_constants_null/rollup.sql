select json_object('kind', kind, 'none', null, 'n', count(*)) as doc from payment group by kind with rollup
