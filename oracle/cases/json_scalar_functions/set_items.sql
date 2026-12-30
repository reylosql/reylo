select to_json(array[generate_series(1, 2)]) as a, generate_series(1, 5) as n from things
