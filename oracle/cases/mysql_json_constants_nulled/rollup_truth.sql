select json_object('k', true, 'n', count(*)) as doc from payment group by true with rollup
