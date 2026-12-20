on run argv
    tell application "Ghostty"
        set cfg to new surface configuration
        set initial working directory of cfg to item 1 of argv
        set initial input of cfg to (item 2 of argv) & return
        if (count of windows) is 0 then
            new window with configuration cfg
        else
            new tab in front window with configuration cfg
        end if
    end tell
end run
