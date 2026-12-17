select json_array(e.id = 3, count(*), sum(e.price), e.id = 3 or sum(e.price) > 0, max(e.id = 1)) as doc from entries e group by e.id
