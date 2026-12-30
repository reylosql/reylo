with w as (select id, live, small from orgs where live = 1) select w.live, w.small, json_object('live', w.live, 'small', w.small) as doc from w where w.small = 2
