select array[[1, 2], [3, 4]] as cells, (select array_agg(array['a', null, id::text]) from grids where id < 0) as words
