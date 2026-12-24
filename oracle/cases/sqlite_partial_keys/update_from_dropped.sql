update members set notes = 'n' from teams t where t.id = 1 and members.tenant = t.tenant and members.email = 'x' returning members.id
