select kind, json_object('kind', 'total', 'n', count(*)) as doc from payment group by kind
