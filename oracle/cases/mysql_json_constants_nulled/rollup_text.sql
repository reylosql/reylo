select json_object('k', 'x', 'n', count(*)) as doc from payment group by 'x' with rollup
