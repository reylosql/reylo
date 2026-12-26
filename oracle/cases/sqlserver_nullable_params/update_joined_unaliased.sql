update members set Note = :note, name = :name from members join teams on teams.id = members.team_id where teams.name = :team
