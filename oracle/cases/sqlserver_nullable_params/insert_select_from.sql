insert into members (team_id, name, note, rank) select t.id, :name, :note, t.id from teams t where t.name = :team
