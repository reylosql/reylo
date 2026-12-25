select json_object('kind', 'org', 'live', live, 'flag', flag, 'small', coalesce(small, 9)) as doc from orgs where live = 1
