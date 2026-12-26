with best as (select team_id, max(rank) as rank from members group by team_id)
update m set Note = :note from members m join best b on b.team_id = m.team_id and b.rank = m.rank
