update m set m.rank = :rank from teams t join (members m join teams o on o.id = m.team_id) on t.id = o.id where t.id = :id
