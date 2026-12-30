update copies c join counts t on t.id = c.id set c.big = :big, c.small = :small where t.whole = :whole and medium_un = :medium
