select json_build_object('outside', unnest(array[1, 2]),
                         'inside', json_array(select json_build_object('n', unnest(array[3, 4])))) as doc
