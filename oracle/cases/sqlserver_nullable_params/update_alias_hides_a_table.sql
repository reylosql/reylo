update x set Note = :note from members x join teams t on t.id = x.team_id where t.name = :team
