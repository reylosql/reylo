select json_array(select json_build_object('n', unnest(array[4, 5]), 'cost', 2.50::numeric)
                  order by unnest(array[3, 2, 1])) as docs
