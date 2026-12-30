select live, max(small) as most, json_object('live', live, 'n', count(*), 'most', max(small), 'all', json_arrayagg(small)) as doc from orgs where live = 1 and small = 2 group by live
