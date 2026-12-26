update m set Note = :note, rank = :rank from members m join teams t on t.id = m.team_id where t.name = :team
