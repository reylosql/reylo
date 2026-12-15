select json_build_object('names', (select string_agg(k, ',') from (values ('a')) t (k) where k = 'z')) as j
