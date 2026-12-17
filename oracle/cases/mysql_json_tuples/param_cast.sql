select json_array(cast(:amount as decimal(12, 2)), cast(:flag as signed)) as doc from entries
