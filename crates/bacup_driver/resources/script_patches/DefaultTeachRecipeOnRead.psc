; Conversion binds Learned to the B21_RecipeLearned_* global that gates
; RecipeToTeach. FO76 keeps the note after teaching, so it stays readable.
Event OnRead()
    If Learned == None || Learned.GetValue() >= 1.0
        Return
    EndIf
    Learned.SetValue(1.0)
    Debug.Notification("Recipe learned.")
EndEvent
