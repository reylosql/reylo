insert into members (team_id, name, note) (select t.id, :name, :note from teams t where t.name = :team)
