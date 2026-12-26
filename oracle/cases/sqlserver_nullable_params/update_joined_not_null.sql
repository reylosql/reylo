update x set note = :note from x join members on members.id = x.id where members.name = :name
