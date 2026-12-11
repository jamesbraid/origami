# Self-test steps the Windows arm64 runner cannot pass, name -> reason. Its desktop session never
# gives the app the foreground or keyboard focus, which the x64 runner does. Output is the hashtable.
@{
    'window is the foreground window' = 'the arm64 desktop never gives the app the foreground'
    'about: the right arrow steps to the next scene' = 'needs keyboard focus'
    'about: Ctrl+C copies them too' = 'needs keyboard focus'
    'about: typing hinv slides the host inventory over the credits' = 'needs keyboard focus'
}
