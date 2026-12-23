select v.id from (select x.team, t.id from links x cross join teams t left join members m on m.id = x.member and m.tenant = t.id where t.id = coalesce(m.tenant, 1)) v where v.team = 2
