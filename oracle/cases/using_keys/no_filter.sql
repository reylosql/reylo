select t.name, s.seats from teams t join stats s using (org_id, id)
