// A stand-in for the real hook script: the real one answers with hookSpecificOutput.additionalContext.
console.log(JSON.stringify({ hookSpecificOutput: { hookEventName: 'SessionStart', additionalContext: 'x' } }));
