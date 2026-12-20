select json_build_object('n', generate_series(1, 1)) as doc from people p order by p.row_items
