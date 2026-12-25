update stays set began = :now, ended = :now, day = :now where id = :id returning began, ended
