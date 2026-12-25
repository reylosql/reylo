select if(live = 1, 'on', 'off') as s, ifnull(small, 9) as t, small, flag from orgs
