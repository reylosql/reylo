select t.tenant from teams t join members m on t.tenant = 1 full join levels u on u.id = t.id group by t.tenant
