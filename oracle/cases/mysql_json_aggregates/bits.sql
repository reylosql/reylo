select json_object('b', max(bits), 'any', bit_or(qty)) as o from sales group by store
