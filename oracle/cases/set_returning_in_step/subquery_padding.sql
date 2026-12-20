select (select json_build_object('n', generate_series(1, 2))
        order by unnest(array[3, 2, 1]) limit 1) as doc
