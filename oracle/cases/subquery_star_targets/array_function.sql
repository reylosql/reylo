select array_to_json(array(select g.* from unnest(array[1.5, 2.25]::numeric[]) g)) as vs, array_to_json(array(select n.* from generate_series(1, 3) n)) as ns
